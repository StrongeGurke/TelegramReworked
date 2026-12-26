**Install:** download `TelegramReworked-Setup.exe` and run it. No admin rights needed.
`TelegramReworked-Portable.exe` is the same program without the installer.

**Coming from 0.4.0 or older?** Install this one by hand, over the old version. You stay
logged in. From now on the app tells you about new versions itself.

The files are not code-signed, so SmartScreen may warn you ("More info" → "Run anyway").
They were built by the public workflow in this repository. You can check that yourself:

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

**New in 0.6.0**
- **Voice messages:** with nothing typed, the send button records one.
- **Polls:** vote, take a vote back, answer quizzes. Right-click a group or channel to make one.
- **Stories** of your contacts and channels, above the chat list.
- **Proxy in one click:** *Settings → Security → Set up for me* finds Tor or another proxy on
  this PC and tells you whether a VPN is connected.
- **Hardening:** other programs cannot inject hooks, and libraries from network shares are refused.
- Voice messages, polls, stories and the proxy search are new and have not been tried with many
  accounts yet. Please report what does not work.

**New in 0.5.1**
- After an update the app says so and links to what is new.
- If GitHub cannot be reached, for example right after Windows started, the app looks for
  a new version again after half an hour instead of twelve hours.

**New in 0.5.0**
- **Several accounts.** Click your picture at the top left. All of them can receive messages.
- **Secret chats**, end-to-end encrypted, with timers and a key picture to compare. New and not
  reviewed by independent experts yet, so please do not bet your safety on them.
- **Update notice.** The app asks GitHub twice a day and tells you. One click installs it.
- **Your archive is back**, along with filters for unread chats, people, groups, channels and bots.
- **Manage chats and bots:** pin, mute, archive, block, leave, delete, members, invite links, bot buttons
  and commands, forwarding, search within a chat.
- **Manage your account:** name, username, bio, photo, who can see what, devices, websites, blocked people.
- **Passcode lock** and more choices under Security and Privacy. Safe ones are the default, and the app
  says what you give up when you change them.
- **GIFs, videos and animated stickers move**, voice messages play, and pictures whose link expired load again.
- **Fixed:** your own messages no longer show up as "New message in a chat".
- [Privacy](https://github.com/StrongeGurke/TelegramReworked/blob/main/PRIVACY.md) and
  [legal notes](https://github.com/StrongeGurke/TelegramReworked/blob/main/docs/LEGAL.md).
