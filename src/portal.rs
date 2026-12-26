//! Sets up the user's own API key at my.telegram.org, so that logging in only
//! takes a phone number and codes. One small HTTPS client, used once and then
//! gone: no browser, no background requests, no automatic retries.

use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::Duration,
};

use schannel::{
    schannel_cred::{Direction, SchannelCred},
    tls_stream::{Builder, HandshakeError},
};

use crate::vault::find_key;

const HOST: &str = "my.telegram.org";
const WAIT: Duration = Duration::from_secs(20);
const MAX_REPLY: u64 = 4 << 20;

/// An error worded for the person logging in.
pub type Res<T> = Result<T, String>;

/// Sends one raw HTTP request and returns the raw reply. Tests swap it out.
type Send = Box<dyn Fn(&str) -> io::Result<Vec<u8>> + std::marker::Send>;

pub struct Portal {
    send: Send,
    pub phone: String,
    random_hash: String,
    cookies: Vec<(String, String)>,
}

struct Reply {
    status: u16,
    body: String,
}

impl Portal {
    /// Ask Telegram to message a confirmation code to the account.
    pub fn start(proxy: &str, phone: &str) -> Res<Self> {
        let proxy = match proxy {
            "" => None,
            // Never fall back to a direct connection.
            p => Some(p.parse().map_err(|_| "The proxy address is not valid")?),
        };
        Self::with(Box::new(move |request| https(proxy, request)), phone)
    }

    fn with(send: Send, phone: &str) -> Res<Self> {
        let phone = clean_phone(phone).ok_or("Enter the number with its country code, like +1 555 010 0100")?;
        let mut portal = Self { send, phone, random_hash: String::new(), cookies: Vec::new() };
        let phone = portal.phone.clone();
        let reply = portal.post("/auth/send_password", &[("phone", &phone)])?;
        portal.random_hash = json_text(&reply.body, "random_hash").ok_or_else(|| complaint(&reply.body))?;
        Ok(portal)
    }

    /// Confirm the code, then read the account's API key, creating it if there is none.
    pub fn finish(&mut self, code: &str) -> Res<(i32, String)> {
        // Any page may set some cookie; only this one means signed in.
        let signed_in = |p: &Self| p.cookies.iter().any(|c| c.0 == "stel_token");
        if !signed_in(self) {
            let (phone, hash) = (self.phone.clone(), self.random_hash.clone());
            let reply = self.post("/auth/login", &[("phone", &phone), ("random_hash", &hash), ("password", code.trim())])?;
            if reply.status != 200 || !signed_in(self) {
                return Err(complaint(&reply.body));
            }
        }
        let result = self.key();
        // Do not leave a web session behind.
        if result.is_ok() {
            let _ = self.request("GET", "/auth/logout", None);
        }
        result
    }

    fn key(&mut self) -> Res<(i32, String)> {
        let mut page = self.request("GET", "/apps", None)?.body;
        if let Some(key) = page_key(&page) {
            return Ok(key);
        }
        if !page.contains("app_create_form") {
            page = self.request("GET", "/apps/new", None)?.body;
        }
        let form = page.find("app_create_form").map(|at| &page[at..]).ok_or("my.telegram.org has changed. Use “Connection settings” instead.")?;
        let form = &form[..form.find("</form>").unwrap_or(form.len())];
        let hash = tags(form).filter(|t| t.starts_with("input")).find(|t| attr(t, "name").as_deref() == Some("hash")).and_then(|t| attr(t, "value"));
        let fields = [
            ("hash", &hash.unwrap_or_default()[..]),
            // Neither name may contain the word Telegram.
            ("app_title", "Reworked Desktop"),
            ("app_shortname", "reworkeddesktop"),
            ("app_url", ""),
            ("app_platform", "desktop"),
            ("app_desc", ""),
        ];
        let reply = self.post("/apps/create", &fields)?;
        // The page is the only reliable answer to whether it worked.
        let page = self.request("GET", "/apps", None)?.body;
        page_key(&page).ok_or_else(|| {
            if reply.status == 200 && reply.body.len() < 8 { "Telegram did not create a key. Try again later.".into() } else { complaint(&reply.body) }
        })
    }

    fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Res<Reply> {
        let body: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        self.request("POST", path, Some(&body.join("&")))
    }

    fn request(&mut self, method: &str, path: &str, body: Option<&str>) -> Res<Reply> {
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nUser-Agent: TelegramReworked\r\nAccept: */*\r\nConnection: close\r\n");
        if !self.cookies.is_empty() {
            let all: Vec<String> = self.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
            head += &format!("Cookie: {}\r\n", all.join("; "));
        }
        if let Some(b) = body {
            head += &format!(
                "Origin: https://{HOST}\r\nX-Requested-With: fetch\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n",
                b.len()
            );
        }
        let raw = (self.send)(&format!("{head}\r\n{}", body.unwrap_or_default())).map_err(|_| "Could not reach my.telegram.org")?;
        let (reply, cookies) = parse_reply(&raw).ok_or("my.telegram.org sent an unreadable reply")?;
        for (name, value) in cookies {
            self.cookies.retain(|c| c.0 != name);
            if !value.is_empty() && value != "deleted" {
                self.cookies.push((name, value));
            }
        }
        Ok(reply)
    }
}

/// `+` and digits only.
pub fn clean_phone(s: &str) -> Option<String> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    let ok = s.chars().all(|c| c.is_ascii_digit() || " +-()./".contains(c)) && (7..=15).contains(&digits.len());
    let digits = digits.strip_prefix("00").unwrap_or(&digits);
    // A leading zero is a national number: the country code is missing.
    (ok && !digits.starts_with('0')).then(|| format!("+{digits}"))
}

// ---------------------------------------------------------------- transport

fn https(proxy: Option<SocketAddr>, request: &str) -> io::Result<Vec<u8>> {
    let tcp = match proxy {
        Some(p) => socks5(p)?,
        None => {
            let mut last = io::ErrorKind::NotFound.into();
            let mut open = None;
            for a in (HOST, 443).to_socket_addrs()? {
                match TcpStream::connect_timeout(&a, WAIT / 2) {
                    Ok(s) => {
                        open = Some(s);
                        break;
                    }
                    Err(e) => last = e,
                }
            }
            open.ok_or(last)?
        }
    };
    tcp.set_read_timeout(Some(WAIT))?;
    tcp.set_write_timeout(Some(WAIT))?;
    // Windows checks the certificate and the host name.
    let cred = SchannelCred::builder().acquire(Direction::Outbound)?;
    let mut tls = Builder::new().domain(HOST).connect(cred, tcp).map_err(|e| match e {
        HandshakeError::Failure(e) => e,
        HandshakeError::Interrupted(_) => io::ErrorKind::TimedOut.into(),
    })?;
    tls.write_all(request.as_bytes())?;
    tls.flush()?;
    let mut out = Vec::new();
    match tls.take(MAX_REPLY).read_to_end(&mut out) {
        // Servers often hang up without a TLS goodbye; the length is checked when parsing.
        Err(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// The proxy resolves the name, so not even the DNS request leaves this PC directly.
fn socks5(proxy: SocketAddr) -> io::Result<TcpStream> {
    let mut s = TcpStream::connect_timeout(&proxy, WAIT / 2)?;
    s.set_read_timeout(Some(WAIT))?;
    s.write_all(&[5, 1, 0])?;
    let mut hello = [0; 2];
    s.read_exact(&mut hello)?;
    if hello != [5, 0] {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut ask = vec![5, 1, 0, 3, HOST.len() as u8];
    ask.extend(HOST.as_bytes());
    ask.extend(443u16.to_be_bytes());
    s.write_all(&ask)?;
    let mut head = [0; 5];
    s.read_exact(&mut head)?;
    if head[1] != 0 {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    // Skip the bound address and port; the first address byte is already read.
    let rest = match head[3] {
        1 => 5,
        4 => 17,
        _ => head[4] as usize + 2,
    };
    s.read_exact(&mut vec![0; rest])?;
    Ok(s)
}

fn parse_reply(raw: &[u8]) -> Option<(Reply, Vec<(String, String)>)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let mut body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let mut cookies = Vec::new();
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        let value = value.trim();
        match &name.to_ascii_lowercase()[..] {
            "set-cookie" => {
                let (k, v) = value.split(';').next()?.split_once('=')?;
                cookies.push((k.trim().to_string(), v.trim().to_string()));
            }
            "transfer-encoding" if value.eq_ignore_ascii_case("chunked") => body = dechunk(&body)?,
            "content-length" => {
                let n = value.parse().ok()?;
                if body.len() < n {
                    return None;
                }
                body.truncate(n);
            }
            _ => {}
        }
    }
    Some((Reply { status, body: String::from_utf8_lossy(&body).into_owned() }, cookies))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&b[..eol]).ok()?;
        let n = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if n == 0 {
            return Some(out);
        }
        out.extend(b.get(..n)?);
        b = b.get(n.checked_add(2)?..)?;
    }
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

// ---------------------------------------------------------------- reading replies

/// One string value from a flat JSON object.
fn json_text(json: &str, name: &str) -> Option<String> {
    let rest = json[json.find(&format!("\"{name}\""))? + name.len() + 2..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut it = rest.chars();
    loop {
        match it.next()? {
            '"' => return Some(out),
            '\\' => match it.next()? {
                'n' | 'r' | 't' => out.push(' '),
                'u' => {
                    let hex: String = it.by_ref().take(4).collect();
                    out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('?'));
                }
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
}

/// How the message about Telegram's own limit starts.
pub const TOO_MANY: &str = "Too many tries";

/// Turn a refusal from the site into one readable line.
fn complaint(body: &str) -> String {
    let text = json_text(body, "text").unwrap_or_else(|| visible(body));
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = text.to_lowercase();
    if low.contains("too many") || low.contains("flood") {
        format!("{TOO_MANY}. Telegram paused this for now, wait until tomorrow")
    } else if text.is_empty() || text.len() > 160 {
        "my.telegram.org refused the request. Try again later.".into()
    } else {
        text
    }
}

/// Everything between `<` and `>`, without scripts, styles and drawings.
fn tags(html: &str) -> impl Iterator<Item = &str> {
    html.split('<').skip(1).filter_map(|t| t.split_once('>').map(|t| t.0))
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let at = tag.match_indices(name).map(|m| m.0).find(|at| tag[..*at].ends_with(char::is_whitespace) && tag[at + name.len()..].starts_with('='))?;
    let rest = &tag[at + name.len() + 1..];
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    Some(rest[1..].split(quote).next()?.replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&"))
}

/// The text of a page plus the values of its fields and copy buttons.
fn visible(html: &str) -> String {
    let mut out = String::new();
    let mut skip: Option<&str> = None;
    for (i, part) in html.split('<').enumerate() {
        let (tag, text) = if i == 0 { ("", part) } else { part.split_once('>').unwrap_or((part, "")) };
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').find(|s| !s.is_empty()).unwrap_or_default();
        if let Some(s) = skip {
            if tag.starts_with('/') && name.eq_ignore_ascii_case(s) {
                skip = None;
                out.push_str(text);
            }
            continue;
        }
        skip = ["script", "style", "svg"].into_iter().find(|s| name.eq_ignore_ascii_case(s) && !tag.starts_with('/') && !tag.ends_with('/'));
        out.push(' ');
        for a in ["value", "data-copy", "data-value"] {
            if let Some(v) = attr(tag, a) {
                out.push_str(&v);
                out.push(' ');
            }
        }
        if skip.is_none() {
            out.push_str(text);
        }
    }
    out
}

/// The key on the "App configuration" page: each value follows its own label.
fn page_key(html: &str) -> Option<(i32, String)> {
    let text = visible(html).to_lowercase().replace("api id", "api_id").replace("api hash", "api_hash");
    let after = |label: &str, ok: &dyn Fn(&str) -> bool| {
        text.match_indices(label).find_map(|(at, _)| {
            let words = text[at + label.len()..].split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
            words.take(12).find(|w| ok(w)).map(String::from)
        })
    };
    let id = after("api_id", &|w| (4..=10).contains(&w.len()) && w.parse::<i32>().is_ok_and(|n| n > 0));
    let hash = after("api_hash", &|w| w.len() == 32 && w.bytes().all(|b| b.is_ascii_hexdigit()));
    match (id, hash) {
        (Some(id), Some(hash)) => Some((id.parse().ok()?, hash)),
        _ => find_key(&text).filter(|_| text.contains("api_hash")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const HASH: &str = "0123456789abcdef0123456789abcdef";

    fn ok(extra: &str, body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\n{extra}Content-Length: {}\r\n\r\n{body}", body.len())
    }

    /// A stand-in for the site: remembers requests and whether a key exists.
    fn site(has_key: bool, new_layout: bool) -> (Send, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = log.clone();
        let send = move |r: &str| {
            let mut seen = seen.lock().unwrap();
            seen.push(r.to_string());
            let logged_in = r.contains("stel_token=tok");
            let created = has_key || seen.iter().any(|r| r.starts_with("POST /apps/create"));
            let config = if new_layout {
                format!(
                    "<svg viewBox='0 0 24 24'><path d='M31456 7 {HASH}'/></svg><dt>API ID</dt><dd><button data-copy=\"7654321\"><svg/></button></dd><dt>API hash</dt><dd>••••<button data-copy='{HASH}'></button></dd>"
                )
            } else {
                format!(
                    "<label for=\"app_id\">App api_id:</label><span><strong>7654321</strong></span><label>App api_hash:</label><span onclick=\"x\">{HASH}</span>"
                )
            };
            let form = "<form id=\"app_create_form\"><input type=\"hidden\" name=\"hash\" value=\"f0rm&amp;1\"/><input name=\"app_title\"></form>";
            Ok(match r.split(' ').nth(1).unwrap() {
                "/auth/send_password" => ok("Set-Cookie: visitor=1\r\n", "{\"random_hash\":\"rnd\"}"),
                "/auth/login" if r.ends_with("password=aB3-xY") => ok("Set-Cookie: stel_token=tok; path=/; HttpOnly\r\n", "true"),
                "/auth/login" => ok("", "Invalid confirmation code!"),
                _ if !logged_in => "HTTP/1.1 302 Found\r\nLocation: /auth\r\nContent-Length: 0\r\n\r\n".into(),
                "/apps" if created => ok("", &config),
                "/apps" if new_layout => ok("", "<a href='/apps/new'>Create</a>"),
                "/apps" | "/apps/new" => ok("", form),
                _ => ok("", "true"),
            }
            .into_bytes())
        };
        (Box::new(send), log)
    }

    #[test]
    fn creates_a_key_once_and_logs_out() {
        for new_layout in [false, true] {
            let (send, log) = site(false, new_layout);
            let mut p = Portal::with(send, "+1 (555) 010-0100").unwrap();
            assert_eq!(p.finish("nope").unwrap_err(), "Invalid confirmation code!");
            assert_eq!(p.finish(" aB3-xY ").unwrap(), (7654321, HASH.into()));
            let log = log.lock().unwrap();
            assert!(log[0].ends_with("phone=%2B15550100100"));
            let created: Vec<_> = log.iter().filter(|r| r.contains("/apps/create")).collect();
            assert_eq!(created.len(), 1);
            assert!(created[0].contains("hash=f0rm%261&app_title=Reworked%20Desktop"));
            assert!(log.last().unwrap().starts_with("GET /auth/logout"));
        }
    }

    #[test]
    fn existing_key_is_reused() {
        for new_layout in [false, true] {
            let (send, log) = site(true, new_layout);
            assert_eq!(Portal::with(send, "+15550100100").unwrap().finish("aB3-xY").unwrap(), (7654321, HASH.into()));
            assert!(!log.lock().unwrap().iter().any(|r| r.contains("/apps/create")));
        }
    }

    #[test]
    fn a_pause_is_explained_and_not_retried() {
        for body in ["Sorry, too many tries. Please try again later.", "{\"text\":\"Sorry, too many tries. Please try again later!\"}"] {
            let tries = Arc::new(Mutex::new(0));
            let n = tries.clone();
            let reply = ok("", body);
            let send = move |_: &str| {
                *n.lock().unwrap() += 1;
                Ok(reply.clone().into_bytes())
            };
            assert!(Portal::with(Box::new(send), "+15550100100").err().unwrap().contains(TOO_MANY));
            assert_eq!(*tries.lock().unwrap(), 1);
        }
    }

    #[test]
    fn phone_numbers() {
        assert_eq!(clean_phone("+49 151 / 000-000 00").as_deref(), Some("+4915100000000"));
        assert_eq!(clean_phone("0049 151 0000000").as_deref(), Some("+491510000000"));
        for bad in ["", "0151 0000000", "+1", "call me", "+1555010010012345678"] {
            assert_eq!(clean_phone(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_broken_proxy_never_means_a_direct_connection() {
        assert!(Portal::start("tor", "+15550100100").err().unwrap().contains("proxy"));
    }

    #[test]
    fn replies() {
        let (r, c) = parse_reply(b"HTTP/1.1 400 Bad\r\nTransfer-Encoding: chunked\r\nset-cookie: a=b=c; x\r\n\r\n3\r\nabc\r\n2;q\r\nde\r\n0\r\n\r\n").unwrap();
        assert_eq!((r.status, &r.body[..], &c[0]), (400, "abcde", &("a".to_string(), "b=c".to_string())));
        assert!(parse_reply(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").is_none());
        assert_eq!(json_text(r#"{"a": "x\u00e9\"y", "b":1}"#, "a").as_deref(), Some("xé\"y"));
        assert_eq!(json_text("{\"b\":1}", "b"), None);
    }

    /// Fetches the public sign-in page. No phone number is involved.
    #[test]
    #[ignore = "needs network"]
    fn live_page() {
        let get = "GET /auth HTTP/1.1\r\nHost: my.telegram.org\r\nConnection: close\r\n\r\n";
        let (r, _) = parse_reply(&https(None, get).unwrap()).unwrap();
        assert_eq!(r.status, 200);
        assert!(r.body.contains("my_send_form") && r.body.contains("random_hash"));
    }
}
