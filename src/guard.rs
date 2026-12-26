//! Hardening of this process, and finding what can hide the connection:
//! a proxy such as Tor on this PC, or a VPN.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

use windows::Win32::{
    NetworkManagement::{
        IpHelper::{GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH},
        Ndis::IfOperStatusUp,
    },
    System::Threading::{ProcessExtensionPointDisablePolicy, ProcessImageLoadPolicy, SetProcessMitigationPolicy},
};

/// Ask Windows to keep foreign code out of this process: no DLLs from network
/// shares or untrusted places, no hooks injected by other programs.
pub fn harden() {
    for (policy, flags) in [(ProcessImageLoadPolicy, 0b011_u32), (ProcessExtensionPointDisablePolicy, 1)] {
        // Older systems may refuse: the app works all the same.
        let _ = unsafe { SetProcessMitigationPolicy(policy, (&raw const flags).cast(), size_of::<u32>()) };
    }
}

/// Where Tor and the usual local proxies listen.
const PORTS: [u16; 6] = [9150, 9050, 1080, 10808, 7890, 7891];

/// The first SOCKS5 proxy on this PC which lets us in without a password.
pub fn local_proxy() -> Option<String> {
    PORTS.into_iter().find(|p| speaks_socks5(*p)).map(|p| format!("127.0.0.1:{p}"))
}

fn speaks_socks5(port: u16) -> bool {
    let wait = Duration::from_millis(400);
    let hello = || -> std::io::Result<bool> {
        let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), wait)?;
        s.set_read_timeout(Some(wait))?;
        s.write_all(&[5, 1, 0])?;
        let mut answer = [0; 2];
        s.read_exact(&mut answer)?;
        Ok(answer == [5, 0])
    };
    hello().unwrap_or(false)
}

/// The name of a VPN connection which is up, as far as Windows can tell.
pub fn vpn() -> Option<String> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 32 << 10;
    for _ in 0..3 {
        // Whole u64s, so the structures inside are aligned.
        let mut buffer = vec![0_u64; size as usize / 8 + 1];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        if unsafe { GetAdaptersAddresses(0, flags, None, Some(first), &mut size) } != 0 {
            continue;
        }
        let mut next = first;
        while let Some(a) = unsafe { next.as_ref() } {
            next = a.Next;
            let name = unsafe { a.FriendlyName.to_string() }.unwrap_or_default();
            let about = unsafe { a.Description.to_string() }.unwrap_or_default();
            // 23 is PPP, which Windows' own VPN uses.
            if a.OperStatus == IfOperStatusUp && (a.IfType == 23 || looks_like_vpn(&format!("{name} {about}"))) {
                return Some(name);
            }
        }
        return None;
    }
    None
}

fn looks_like_vpn(text: &str) -> bool {
    let text = text.to_lowercase();
    ["vpn", "wireguard", "wintun", "tap-windows", "nordlynx", "tailscale", "warp"].iter().any(|k| text.contains(k))
}

#[cfg(test)]
mod tests {
    #[test]
    fn vpn_adapters_are_recognised() {
        assert!(super::looks_like_vpn("Local Area Connection Wintun Userspace Tunnel"));
        assert!(!super::looks_like_vpn("Ethernet Realtek PCIe GbE Family Controller"));
    }

    #[test]
    #[ignore = "asks this PC"]
    fn live_probe() {
        super::harden();
        println!("proxy {:?}, vpn {}", super::local_proxy(), super::vpn().is_some());
    }
}
