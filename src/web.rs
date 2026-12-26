//! One small HTTPS client for the two places besides Telegram's servers this app ever
//! talks to: my.telegram.org while setting up a key, and GitHub when looking for updates.
//! No cookies, no cache, no automatic retries.

use std::{
    io::{self, Read, Write},
    net::{AddrParseError, SocketAddr, TcpStream, ToSocketAddrs},
    time::Duration,
};

use schannel::{
    schannel_cred::{Direction, SchannelCred},
    tls_stream::{Builder, HandshakeError},
};

const WAIT: Duration = Duration::from_secs(20);
/// Large enough for the installer, small enough not to fill the memory.
const MAX_REPLY: u64 = 64 << 20;

pub struct Reply {
    pub status: u16,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| &h.1[..])
    }
}

/// An unusable proxy is an error. It never means a direct connection.
pub fn proxy(setting: &str) -> Result<Option<SocketAddr>, AddrParseError> {
    if setting.is_empty() { Ok(None) } else { setting.parse().map(Some) }
}

pub fn https(host: &str, proxy: Option<SocketAddr>, request: &str) -> io::Result<Vec<u8>> {
    let tcp = match proxy {
        Some(p) => socks5(p, host)?,
        None => {
            let mut last = io::ErrorKind::NotFound.into();
            let mut open = None;
            for a in (host, 443).to_socket_addrs()? {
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
    let mut tls = Builder::new().domain(host).connect(cred, tcp).map_err(|e| match e {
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
fn socks5(proxy: SocketAddr, host: &str) -> io::Result<TcpStream> {
    let mut s = TcpStream::connect_timeout(&proxy, WAIT / 2)?;
    s.set_read_timeout(Some(WAIT))?;
    s.write_all(&[5, 1, 0])?;
    let mut hello = [0; 2];
    s.read_exact(&mut hello)?;
    if hello != [5, 0] {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut ask = vec![5, 1, 0, 3, host.len() as u8];
    ask.extend(host.as_bytes());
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

pub fn parse_reply(raw: &[u8]) -> Option<Reply> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string())).collect();
    let mut r = Reply { status, headers, body: raw[split + 4..].to_vec() };
    if r.header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        r.body = dechunk(&r.body)?;
    } else if let Some(n) = r.header("content-length") {
        let n = n.parse().ok()?;
        if r.body.len() < n {
            return None;
        }
        r.body.truncate(n);
    }
    Some(r)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        let r = parse_reply(b"HTTP/1.1 400 Bad\r\nTransfer-Encoding: chunked\r\nSet-Cookie: a=b=c; x\r\n\r\n3\r\nabc\r\n2;q\r\nde\r\n0\r\n\r\n").unwrap();
        assert_eq!((r.status, &r.text()[..], r.header("set-cookie")), (400, "abcde", Some("a=b=c; x")));
        assert!(parse_reply(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").is_none());
        assert_eq!(parse_reply(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokay").unwrap().text(), "ok");
    }

    #[test]
    fn proxies() {
        assert_eq!(proxy(""), Ok(None));
        assert_eq!(proxy("127.0.0.1:9050"), Ok(Some(([127, 0, 0, 1], 9050).into())));
        assert!(proxy("tor").is_err());
    }
}
