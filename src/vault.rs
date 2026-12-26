//! The only thing this app writes about you: one DPAPI-encrypted file holding
//! settings, API credentials and the session key. Messages, contacts and media
//! are never cached on disk.

use std::{fs, io, net::SocketAddr, path::PathBuf};

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::*;
use windows::core::w;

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
}

/// Name in the vault and default.
const TOGGLES: [(&str, bool); 14] = [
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
}

/// Name in the vault, default, number of options.
const CHOICES: [(&str, u8, u8); 8] =
    [("accent", 0, 6), ("text", 1, 4), ("motion", 0, 3), ("scroll", 1, 3), ("idle", 0, 3), ("who", 0, 3), ("spot", 1, 3), ("stay", 1, 4)];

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
    toggles: [bool; TOGGLES.len()],
    choices: [u8; CHOICES.len()],
}

impl Default for Settings {
    fn default() -> Self {
        Self { api_id: 0, api_hash: String::new(), proxy: String::new(), place: None, paused: 0, toggles: TOGGLES.map(|t| t.1), choices: CHOICES.map(|c| c.1) }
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

/// The logged-in account: home datacenter, own user id + access hash, keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub home_dc: i32,
    pub user: (i64, i64),
    pub keys: Vec<DcKey>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vault {
    pub settings: Settings,
    pub account: Option<Account>,
}

impl Vault {
    fn path() -> io::Result<PathBuf> {
        let base = std::env::var_os("APPDATA").ok_or(io::ErrorKind::NotFound)?;
        Ok(PathBuf::from(base).join("TelegramReworked").join("vault.bin"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(fs::read)
            .ok()
            .and_then(|sealed| dpapi(&sealed, false).ok())
            .and_then(|plain| Self::parse(&String::from_utf8(plain).ok()?))
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let path = Self::path()?;
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, dpapi(self.serialize().as_bytes(), true)?)?;
        fs::rename(tmp, path)
    }

    fn serialize(&self) -> String {
        let s = &self.settings;
        let mut out = format!("api_id={}\napi_hash={}\nproxy={}\n", s.api_id, s.api_hash, s.proxy);
        for ((name, _), on) in TOGGLES.iter().zip(s.toggles) {
            out += &format!("{name}={on}\n");
        }
        for ((name, ..), value) in CHOICES.iter().zip(s.choices) {
            out += &format!("{name}={value}\n");
        }
        if s.paused > 0 {
            out += &format!("paused={}\n", s.paused);
        }
        if let Some(p) = s.place {
            out += &format!("place={}\n", p.map(|v| v.to_string()).join(" "));
        }
        if let Some(a) = &self.account {
            out += &format!("account={} {} {}\n", a.home_dc, a.user.0, a.user.1);
            for k in &a.keys {
                let hex: String = k.key.iter().map(|b| format!("{b:02x}")).collect();
                out += &format!("dc={} {} {} {hex}\n", k.id, k.v4, k.v6);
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
                "place" => {
                    let p: Vec<i32> = value.split(' ').filter_map(|v| v.parse().ok()).collect();
                    s.place = p.try_into().ok();
                }
                "account" => {
                    let mut p = value.split(' ');
                    v.account = Some(Account { home_dc: p.next()?.parse().ok()?, user: (p.next()?.parse().ok()?, p.next()?.parse().ok()?), keys: Vec::new() });
                }
                "dc" => {
                    let p: Vec<_> = value.split(' ').collect();
                    let [id, v4, v6, hex] = p[..] else { return None };
                    let mut key = [0; 256];
                    if hex.len() != 512 {
                        return None;
                    }
                    for (i, b) in key.iter_mut().enumerate() {
                        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
                    }
                    v.account.as_mut()?.keys.push(DcKey { id: id.parse().ok()?, v4: v4.parse().ok()?, v6: v6.parse().ok()?, key });
                }
                _ => {
                    if let Some(i) = TOGGLES.iter().position(|t| t.0 == name) {
                        s.toggles[i] = value == "true";
                    } else if let Some(i) = CHOICES.iter().position(|c| c.0 == name) {
                        s.choices[i] = value.parse().ok().filter(|v| *v < CHOICES[i].2).unwrap_or(CHOICES[i].1);
                    }
                }
            }
        }
        Some(v)
    }
}

/// Seal or open a blob with a key only the current Windows user can derive.
fn dpapi(data: &[u8], seal: bool) -> io::Result<Vec<u8>> {
    let blob = |b: &[u8]| CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
    let (input, entropy) = (blob(data), blob(b"TelegramReworked/vault/1"));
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
            ..Default::default()
        };
        settings.flip(Toggle::Told);
        settings.set(Choice::Accent, 3);
        settings.set(Choice::Stay, 3);
        Vault {
            settings,
            account: Some(Account {
                home_dc: 4,
                user: (123, -987654321),
                keys: vec![DcKey { id: 4, v4: "1.2.3.4:443".parse().unwrap(), v6: "[2001::a]:443".parse().unwrap(), key: std::array::from_fn(|i| i as u8) }],
            }),
        }
    }

    #[test]
    fn roundtrip() {
        assert_eq!(Vault::parse(&sample().serialize()), Some(sample()));
        assert_eq!(Vault::parse(&Vault::default().serialize()), Some(Vault::default()));
    }

    #[test]
    fn sealed_blob_hides_and_restores() {
        let plain = sample().serialize();
        let sealed = dpapi(plain.as_bytes(), true).unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"127.0.0.1"));
        assert_eq!(dpapi(&sealed, false).unwrap(), plain.as_bytes());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(dpapi(&bad, false).is_err());
    }

    #[test]
    fn corrupt_input_is_rejected() {
        assert_eq!(Vault::parse("dc=1 2 3"), None);
        assert_eq!(Vault::parse("garbage"), None);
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

    #[test]
    fn out_of_range_choices_fall_back() {
        let s = Vault::parse("accent=200\nmotion=x\nplace=1 2").unwrap().settings;
        assert_eq!((s.get(Choice::Accent), s.get(Choice::Motion), s.place), (0, 0, None));
    }
}
