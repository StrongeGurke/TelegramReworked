//! The only thing this app writes about you: one DPAPI-encrypted file holding settings,
//! session keys and, unless turned off, secret chats, which exist nowhere else. Ordinary
//! messages, contacts and media are never cached on disk. A passcode adds a second layer
//! around everything but the settings.

use std::{
    fs,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
};

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::*;
use windows::core::w;

use crate::secret::Secret;

/// On/off settings. The order matches `TOGGLES`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Toggle {
    Capture,
    Photos,
    Previews,
    Avatars,
    Popups,
    Sound,
    EnterSends,
    OnTop,
    Dense,
    Remember,
    /// Popups at the top of the desktop while another window is in front.
    Desktop,
    /// No popups over full-screen apps.
    Quiet,
    Autostart,
    /// Whether the user knows that closing the window does not quit.
    Told,
    /// GIFs and animated stickers move by themselves.
    Play,
    /// Ask GitHub for a newer version.
    Updates,
    /// Stay connected with the accounts that are not on screen.
    AllAccounts,
    /// Let Telegram fetch pages for link previews.
    LinkPreviews,
    /// Open links that hide their target without asking.
    TrustLinks,
    /// Leave location and camera data in photos.
    KeepExif,
    /// Let copied messages into the clipboard history.
    ClipHistory,
    /// Take copied messages out of the clipboard after a minute.
    ClipWipe,
    /// Secret chats survive quitting.
    KeepSecrets,
    /// Lock when the window is closed or minimised.
    LockHidden,
    /// Ten wrong passcodes log out.
    WipeOnFail,
    /// Ask before a message is sent to a group or channel.
    AskGroups,
}

/// Name in the vault and default.
pub const TOGGLES: [(&str, bool); 26] = [
    ("hide_capture", true),
    ("auto_photos", true),
    ("previews", true),
    ("avatars", true),
    ("popups", true),
    ("sound", false),
    ("enter_sends", true),
    ("on_top", false),
    ("dense", false),
    ("remember", true),
    ("desktop", true),
    ("quiet", true),
    ("autostart", false),
    ("told", false),
    ("play", true),
    ("updates", true),
    ("all_accounts", true),
    ("link_previews", false),
    ("trust_links", false),
    ("keep_exif", false),
    ("clip_history", false),
    ("clip_wipe", false),
    ("keep_secrets", true),
    ("lock_hidden", false),
    ("wipe_on_fail", false),
    ("ask_groups", false),
];

/// One-of-many settings. The order matches `CHOICES`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    Accent,
    Text,
    Motion,
    Scroll,
    /// When to stay connected: also when closed, also when minimised, only while open.
    Idle,
    /// Whose messages pop up: all, all but channels, people only.
    Who,
    Spot,
    Stay,
    /// Lock after this long without input.
    AutoLock,
}

/// Name in the vault, default, number of options.
const CHOICES: [(&str, u8, u8); 9] =
    [("accent", 0, 6), ("text", 1, 4), ("motion", 0, 3), ("scroll", 1, 3), ("idle", 0, 3), ("who", 0, 3), ("spot", 1, 3), ("stay", 1, 4), ("autolock", 0, 5)];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub api_id: i32,
    pub api_hash: String,
    /// `host:port` of a SOCKS5 proxy, empty for a direct connection.
    pub proxy: String,
    /// Window rectangle, and 1 when maximised.
    pub place: Option<[i32; 5]>,
    /// Telegram refuses new API keys until about this time.
    pub paused: i64,
    /// Wrong passcodes in a row.
    pub tries: u32,
    /// The newest version the user was told about.
    pub seen: String,
    toggles: [bool; TOGGLES.len()],
    choices: [u8; CHOICES.len()],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_id: 0,
            api_hash: String::new(),
            proxy: String::new(),
            place: None,
            paused: 0,
            tries: 0,
            seen: String::new(),
            toggles: TOGGLES.map(|t| t.1),
            choices: CHOICES.map(|c| c.1),
        }
    }
}

impl Settings {
    pub fn on(&self, t: Toggle) -> bool {
        self.toggles[t as usize]
    }

    pub fn flip(&mut self, t: Toggle) {
        self.toggles[t as usize] ^= true;
    }

    pub fn get(&self, c: Choice) -> u8 {
        self.choices[c as usize]
    }

    pub fn set(&mut self, c: Choice, value: u8) {
        if value < CHOICES[c as usize].2 {
            self.choices[c as usize] = value;
        }
    }
}

/// The app's own key, baked in at build time. People then log in without ever seeing one.
pub fn built_in_key() -> Option<(i32, String)> {
    let (id, hash) = (option_env!("TELEGRAM_API_ID")?, option_env!("TELEGRAM_API_HASH")?);
    find_key(&format!("{id} {hash}"))
}

/// Find an API ID and hash in any text, such as the whole copied my.telegram.org page.
pub fn find_key(text: &str) -> Option<(i32, String)> {
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
    let hash = words.iter().position(|w| w.len() == 32 && w.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let id = words[..hash].iter().rev().find_map(|w| w.parse().ok().filter(|i| *i > 0))?;
    Some((id, words[hash].to_lowercase()))
}

impl Settings {
    /// The user's own key if there is one, otherwise the built-in one.
    pub fn key(&self) -> Option<(i32, String)> {
        if self.api_id > 0 { Some((self.api_id, self.api_hash.clone())) } else { built_in_key() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DcKey {
    pub id: i32,
    pub v4: SocketAddr,
    pub v6: SocketAddr,
    pub key: [u8; 256],
}

/// A logged-in account: home datacenter, own user id + access hash, keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub home_dc: i32,
    pub user: (i64, i64),
    pub keys: Vec<DcKey>,
    /// The API key it was logged in with. Another one must not take over its session.
    pub api: Option<(i32, String)>,
    pub name: String,
    /// Position in the queue of secret messages, and when it was last looked at.
    pub queue: (i32, i32),
    pub secrets: Vec<Secret>,
}

/// The second layer around the accounts.
#[derive(Clone, Debug, PartialEq)]
pub struct Lock {
    salt: Vec<u8>,
    /// Derived from the passcode. Unknown until it was entered.
    key: Option<Vec<u8>>,
    /// The accounts as they are on disk while the passcode is unknown.
    sealed: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vault {
    pub settings: Settings,
    pub accounts: Vec<Account>,
    /// User id of the account on screen.
    pub active: i64,
    pub lock: Option<Lock>,
    /// The file exists but cannot be read, so it must not be replaced silently.
    pub broken: bool,
}

impl Vault {
    fn path() -> io::Result<PathBuf> {
        let base = std::env::var_os("APPDATA").ok_or(io::ErrorKind::NotFound)?;
        Ok(PathBuf::from(base).join("TelegramReworked").join("vault.bin"))
    }

    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    /// The previous version steps in when the newest one is damaged, for example by a power cut.
    fn load_from(path: &Path) -> Self {
        let read = |p: &Path| {
            let plain = dpapi(&fs::read(p).ok()?, false, OUTER).ok()?;
            Self::parse(&String::from_utf8(plain).ok()?)
        };
        let spare = path.with_extension("bak");
        read(path).or_else(|| read(&spare)).unwrap_or_else(|| Self { broken: path.exists() || spare.exists(), ..Default::default() })
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.save_to(&Self::path()?)
    }

    fn save_to(&mut self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let sealed = dpapi(self.serialize()?.as_bytes(), true, OUTER)?;
        let tmp = path.with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&sealed)?;
        // Otherwise a power cut can leave an empty file behind, and with it no login.
        f.sync_all()?;
        drop(f);
        if std::mem::take(&mut self.broken) {
            let _ = fs::rename(path, path.with_extension("damaged"));
        } else if path.exists() {
            fs::rename(path, path.with_extension("bak"))?;
        }
        fs::rename(tmp, path)
    }

    /// Save so that no older version with a removed account is left.
    pub fn save_clean(&mut self) -> io::Result<()> {
        self.save()?;
        self.save()
    }

    pub fn locked(&self) -> bool {
        self.lock.as_ref().is_some_and(|l| l.key.is_none())
    }

    /// Whether anybody is logged in, as far as can be told while locked.
    pub fn in_use(&self) -> bool {
        self.locked() || !self.accounts.is_empty()
    }

    /// Open the accounts, or check the passcode again if they are open already.
    pub fn unlock(&mut self, passcode: &str) -> bool {
        let Some(l) = &mut self.lock else { return true };
        let key = stretch(passcode, &l.salt);
        if let Some(known) = &l.key {
            return *known == key;
        }
        let Some(text) = dpapi(&l.sealed, false, &key).ok().and_then(|p| String::from_utf8(p).ok()) else { return false };
        let Some(v) = Self::parse(&text) else { return false };
        (l.key, l.sealed) = (Some(key), Vec::new());
        (self.accounts, self.active) = (v.accounts, v.active);
        true
    }

    /// Set, change or remove the passcode. Only while unlocked.
    pub fn set_passcode(&mut self, passcode: Option<&str>) {
        self.lock = passcode.map(|p| {
            let salt = crate::secret::random::<16>().to_vec();
            Lock { key: Some(stretch(p, &salt)), salt, sealed: Vec::new() }
        });
    }

    pub fn account(&mut self, user: i64) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.user.0 == user)
    }

    fn serialize(&self) -> io::Result<String> {
        let s = &self.settings;
        let mut out = format!("api_id={}\napi_hash={}\nproxy={}\n", s.api_id, s.api_hash, s.proxy);
        for ((name, _), on) in TOGGLES.iter().zip(s.toggles) {
            out += &format!("{name}={on}\n");
        }
        for ((name, ..), value) in CHOICES.iter().zip(s.choices) {
            out += &format!("{name}={value}\n");
        }
        for (name, n) in [("paused", s.paused), ("tries", s.tries as i64)] {
            if n > 0 {
                out += &format!("{name}={n}\n");
            }
        }
        if !s.seen.is_empty() {
            out += &format!("seen={}\n", s.seen);
        }
        if let Some(p) = s.place {
            out += &format!("place={}\n", p.map(|v| v.to_string()).join(" "));
        }
        match &self.lock {
            Some(l) => {
                let sealed = match &l.key {
                    Some(key) => dpapi(self.accounts_text().as_bytes(), true, key)?,
                    None => l.sealed.clone(),
                };
                out += &format!("lock={} {}\n", hex(&l.salt), hex(&sealed));
            }
            None => out += &self.accounts_text(),
        }
        Ok(out)
    }

    fn accounts_text(&self) -> String {
        let mut out = format!("active={}\n", self.active);
        for a in &self.accounts {
            out += &format!("account={} {} {}\n", a.home_dc, a.user.0, a.user.1);
            for k in &a.keys {
                out += &format!("dc={} {} {} {}\n", k.id, k.v4, k.v6, hex(&k.key));
            }
            if let Some((id, hash)) = &a.api {
                out += &format!("key={id} {hash}\n");
            }
            out += &format!("name={}\nqueue={} {}\n", a.name.replace(['\n', '\r'], " "), a.queue.0, a.queue.1);
            let keep = self.settings.on(Toggle::KeepSecrets);
            for s in &a.secrets {
                out += &format!("secret={}\n", hex(&s.save(keep)));
            }
        }
        out
    }

    fn parse(text: &str) -> Option<Self> {
        let mut v = Self::default();
        for line in text.lines() {
            let (name, value) = line.split_once('=')?;
            let s = &mut v.settings;
            match name {
                "api_id" => s.api_id = value.parse().ok()?,
                "api_hash" => s.api_hash = value.into(),
                "proxy" => s.proxy = value.into(),
                "paused" => s.paused = value.parse().unwrap_or(0),
                "tries" => s.tries = value.parse().unwrap_or(0),
                "seen" => s.seen = value.into(),
                "place" => {
                    let p: Vec<i32> = value.split(' ').filter_map(|v| v.parse().ok()).collect();
                    s.place = p.try_into().ok();
                }
                "lock" => {
                    let (salt, sealed) = value.split_once(' ')?;
                    v.lock = Some(Lock { salt: unhex(salt)?, key: None, sealed: unhex(sealed)? });
                }
                "active" => v.active = value.parse().ok()?,
                "account" => {
                    let mut p = value.split(' ');
                    let a = Account { home_dc: p.next()?.parse().ok()?, user: (p.next()?.parse().ok()?, p.next()?.parse().ok()?), ..Default::default() };
                    v.accounts.push(a);
                }
                "dc" => {
                    let p: Vec<_> = value.split(' ').collect();
                    let [id, v4, v6, key] = p[..] else { return None };
                    let key = unhex(key)?.try_into().ok()?;
                    v.accounts.last_mut()?.keys.push(DcKey { id: id.parse().ok()?, v4: v4.parse().ok()?, v6: v6.parse().ok()?, key });
                }
                "key" => {
                    let (id, hash) = value.split_once(' ')?;
                    v.accounts.last_mut()?.api = Some((id.parse().ok()?, hash.into()));
                }
                "name" => v.accounts.last_mut()?.name = value.into(),
                "queue" => {
                    let (qts, date) = value.split_once(' ')?;
                    v.accounts.last_mut()?.queue = (qts.parse().ok()?, date.parse().ok()?);
                }
                // A damaged secret chat must not take the login with it.
                "secret" => v.accounts.last_mut()?.secrets.extend(unhex(value).and_then(|b| Secret::load(&b))),
                _ => {
                    if let Some(i) = TOGGLES.iter().position(|t| t.0 == name) {
                        s.toggles[i] = value == "true";
                    } else if let Some(i) = CHOICES.iter().position(|c| c.0 == name) {
                        s.choices[i] = value.parse().ok().filter(|v| *v < CHOICES[i].2).unwrap_or(CHOICES[i].1);
                    }
                }
            }
        }
        if let Some(first) = v.accounts.first()
            && !v.accounts.iter().any(|a| a.user.0 == v.active)
        {
            v.active = first.user.0;
        }
        Some(v)
    }
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    b.len().is_multiple_of(2).then(|| b.as_chunks::<2>().0.iter().map(|p| Some(digit(p[0])? << 4 | digit(p[1])?)).collect())?
}

/// Makes guessing a passcode slow, about a third of a second for each try.
fn stretch(passcode: &str, salt: &[u8]) -> Vec<u8> {
    let mut key = vec![0; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha512>(passcode.as_bytes(), salt, if cfg!(test) { 10 } else { 400_000 }, &mut key);
    [b"TelegramReworked/passcode/1", &key[..]].concat()
}

const OUTER: &[u8] = b"TelegramReworked/vault/1";

/// Seal or open a blob with a key only the current Windows user can derive.
fn dpapi(data: &[u8], seal: bool, entropy: &[u8]) -> io::Result<Vec<u8>> {
    let blob = |b: &[u8]| CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
    let (input, entropy) = (blob(data), blob(entropy));
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if seal {
            CryptProtectData(&input, w!("TelegramReworked"), Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN as _, &mut out)
        } else {
            CryptUnprotectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN as _, &mut out)
        }
        .map_err(io::Error::other)?;
        let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let vec = slice.to_vec();
        slice.fill(0);
        LocalFree(Some(HLOCAL(out.pbData as _)));
        Ok(vec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vault {
        let mut settings = Settings {
            api_id: 42,
            api_hash: "abc".into(),
            proxy: "127.0.0.1:9050".into(),
            place: Some([-8, 0, 900, 700, 1]),
            paused: 99,
            tries: 3,
            seen: "0.9.1".into(),
            ..Default::default()
        };
        settings.flip(Toggle::Told);
        settings.set(Choice::Accent, 3);
        settings.set(Choice::Stay, 3);
        let one = Account {
            home_dc: 4,
            user: (123, -987654321),
            keys: vec![DcKey { id: 4, v4: "1.2.3.4:443".parse().unwrap(), v6: "[2001::a]:443".parse().unwrap(), key: std::array::from_fn(|i| i as u8) }],
            api: Some((42, "abc".into())),
            name: "Alex = Demo".into(),
            queue: (7, 1_700_000_000),
            secrets: vec![Secret::default()],
        };
        let two = Account { home_dc: 2, user: (456, 5), ..Default::default() };
        Vault { settings, accounts: vec![one, two], active: 456, ..Default::default() }
    }

    #[test]
    fn roundtrip() {
        assert_eq!(Vault::parse(&sample().serialize().unwrap()), Some(sample()));
        assert_eq!(Vault::parse(&Vault::default().serialize().unwrap()), Some(Vault::default()));
    }

    #[test]
    fn sealed_blob_hides_and_restores() {
        let plain = sample().serialize().unwrap();
        let sealed = dpapi(plain.as_bytes(), true, OUTER).unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"127.0.0.1"));
        assert_eq!(dpapi(&sealed, false, OUTER).unwrap(), plain.as_bytes());
        assert!(dpapi(&sealed, false, b"other").is_err());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(dpapi(&bad, false, OUTER).is_err());
    }

    #[test]
    fn a_passcode_hides_the_accounts_even_from_the_file() {
        let mut v = sample();
        v.set_passcode(Some("correct horse"));
        let text = v.serialize().unwrap();
        assert!(!text.contains("account=") && !text.contains("Alex") && text.contains("lock="));
        let mut again = Vault::parse(&text).unwrap();
        assert!(again.locked() && again.in_use() && again.accounts.is_empty());
        // Saving settings while locked must not lose the accounts.
        again.settings.flip(Toggle::Dense);
        let mut again = Vault::parse(&again.serialize().unwrap()).unwrap();
        assert!(!again.unlock("wrong") && again.locked());
        assert!(again.unlock("correct horse") && !again.locked());
        assert_eq!((&again.accounts, again.active), (&sample().accounts, 456));
        assert!(!again.unlock("wrong") && again.unlock("correct horse"));
        again.set_passcode(None);
        assert_eq!(Vault::parse(&again.serialize().unwrap()).unwrap().accounts, sample().accounts);
    }

    #[test]
    fn a_damaged_file_does_not_cost_the_login() {
        let dir = std::env::temp_dir().join(format!("tr-vault-{}", std::process::id()));
        let path = dir.join("vault.bin");
        let mut v = sample();
        v.save_to(&path).unwrap();
        v.settings.flip(Toggle::Dense);
        v.save_to(&path).unwrap();
        assert_eq!(Vault::load_from(&path), v);
        // A power cut left an empty file: the version before it is used.
        fs::write(&path, b"").unwrap();
        assert_eq!(Vault::load_from(&path).accounts, v.accounts);
        fs::remove_file(&path).unwrap();
        assert_eq!(Vault::load_from(&path).accounts, v.accounts);
        // Nothing readable at all: keep it for later instead of writing over it.
        fs::write(&path, b"x").unwrap();
        fs::write(path.with_extension("bak"), b"y").unwrap();
        let mut empty = Vault::load_from(&path);
        assert!(empty.broken && empty.accounts.is_empty());
        empty.save_to(&path).unwrap();
        assert_eq!(fs::read(path.with_extension("damaged")).unwrap(), b"x");
        assert!(!Vault::load_from(&path).broken);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_input_is_rejected() {
        assert_eq!(Vault::parse("dc=1 2 3"), None);
        assert_eq!(Vault::parse("garbage"), None);
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("012"), None);
    }

    #[test]
    fn key_is_found_in_a_copied_page() {
        let hash = "0123456789ABCDEF0123456789abcdef";
        let page = format!("App configuration\nApp api_id:\n1234567\nApp api_hash:\n{hash}\nApp title: 2 cats\nTest configuration: 192.0.2.1:443 DC 2");
        assert_eq!(find_key(&page), Some((1234567, hash.to_lowercase())));
        assert_eq!(find_key(&format!("42 {hash}")).unwrap().0, 42);
        for bad in ["", "1234567", hash, &format!("0 {hash}"), &format!("99999999999 {hash}")] {
            assert_eq!(find_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn own_key_wins_over_the_built_in_one() {
        let own = Settings { api_id: 7, api_hash: "x".into(), ..Default::default() };
        assert_eq!(own.key(), Some((7, "x".into())));
        assert_eq!(Settings::default().key(), built_in_key());
    }

    #[test]
    fn older_vaults_still_open() {
        let old = "api_id=7\napi_hash=ab\nproxy=\nhide_capture=false\nsleep=true\nauto_photos=true\npreviews=false\n";
        let s = Vault::parse(old).unwrap().settings;
        assert_eq!((s.api_id, s.on(Toggle::Capture), s.on(Toggle::Previews), s.on(Toggle::Photos)), (7, false, false, true));
        // "sleep" is gone: messages now arrive in the background unless that is turned off.
        assert_eq!((s.get(Choice::Idle), s.on(Toggle::Desktop), s.on(Toggle::Autostart)), (0, true, false));
        assert_eq!((s.on(Toggle::Popups), s.on(Toggle::Sound), s.get(Choice::Text)), (true, false, 1));
    }

    /// The file version 0.4 wrote: updating must not ask anyone to log in again.
    #[test]
    fn a_login_from_the_previous_version_survives() {
        let key: String = (0..256).map(|i| format!("{:02x}", i as u8)).collect();
        let old =
            format!("api_id=7\napi_hash=ab\nproxy=\ntold=true\nstay=1\naccount=4 123 -9\ndc=4 1.2.3.4:443 [::1]:443 {key}\ndc=2 1.2.3.5:443 [::2]:443 {key}\n");
        let v = Vault::parse(&old).unwrap();
        assert_eq!((v.accounts.len(), v.active, v.accounts[0].home_dc, v.accounts[0].keys.len()), (1, 123, 4, 2));
        assert_eq!(v.accounts[0].keys[1].key[9], 9);
        assert_eq!(Vault::parse(&v.serialize().unwrap()), Some(v));
    }

    #[test]
    fn out_of_range_choices_fall_back() {
        let s = Vault::parse("accent=200\nmotion=x\nplace=1 2").unwrap().settings;
        assert_eq!((s.get(Choice::Accent), s.get(Choice::Motion), s.place), (0, 0, None));
    }
}
