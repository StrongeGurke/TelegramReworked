//! Looks for a newer version on GitHub and installs it once the user agrees.
//! The request carries nothing about the user or the installed version. Turned off, nothing is asked at all.

use std::{io, path::PathBuf, process::Command};

use sha2::Digest;

use crate::{json::Json, web};

pub const PROJECT: &str = "StrongeGurke/TelegramReworked";
const INSTALLER: &str = "TelegramReworked-Setup.exe";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

/// The newest release, if it is newer than this app.
pub fn check(proxy: &str) -> Result<Option<Release>, String> {
    let _ = std::fs::remove_dir_all(folder());
    let reply = get(proxy, &format!("https://api.github.com/repos/{PROJECT}/releases/latest")).map_err(|_| "Could not reach GitHub")?;
    let release = newest(&reply.text()).ok_or("GitHub sent an unreadable reply")?;
    Ok(Some(release).filter(|r| newer(&r.version, env!("CARGO_PKG_VERSION"))))
}

fn newest(json: &str) -> Option<Release> {
    let j = Json::parse(json)?;
    let file = j.get("assets").list().iter().find(|a| a.get("name").text() == INSTALLER)?;
    let version = j.get("tag_name").text().trim_start_matches('v');
    let url = file.get("browser_download_url").text();
    let sha256 = file.get("digest").text().strip_prefix("sha256:")?;
    let sound = numbers(version).is_some() && sha256.len() == 64 && url.starts_with(&format!("https://github.com/{PROJECT}/releases/download/"));
    sound.then(|| Release { version: version.into(), url: url.into(), sha256: sha256.to_lowercase() })
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    v.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<_>>>()?.try_into().ok()
}

fn newer(a: &str, b: &str) -> bool {
    numbers(a) > numbers(b)
}

fn get(proxy: &str, url: &str) -> io::Result<web::Reply> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let proxy = web::proxy(proxy).map_err(|_| bad())?;
    let mut url = url.to_string();
    for _ in 0..4 {
        let (host, path) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or_else(bad)?;
        // Downloads are served from GitHub's own storage, and from nowhere else.
        if !(host == "api.github.com" || host == "github.com" || host.ends_with(".githubusercontent.com")) {
            return Err(bad());
        }
        let request = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: TelegramReworked\r\nAccept: */*\r\nConnection: close\r\n\r\n");
        let reply = web::parse_reply(&web::https(host, proxy, &request)?).ok_or_else(bad)?;
        match (reply.status, reply.header("location")) {
            (200, _) => return Ok(reply),
            (301 | 302 | 307 | 308, Some(to)) => url = to.into(),
            _ => return Err(io::ErrorKind::NotFound.into()),
        }
    }
    Err(bad())
}

fn folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("TelegramReworked-Update")
}

/// The copy put there by the installer. The portable one has to be replaced by hand.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("unins000.exe").exists())
}

/// Download the installer, check it and start it. It closes this app and opens the new one.
pub fn install(proxy: &str, r: &Release) -> Result<(), String> {
    let file = get(proxy, &r.url).map_err(|_| "The download failed")?.body;
    let sum: String = sha2::Sha256::digest(&file).iter().map(|b| format!("{b:02x}")).collect();
    if sum != r.sha256 {
        return Err("The download was damaged, so it was not started".into());
    }
    let run = || {
        std::fs::create_dir_all(folder())?;
        let path = folder().join(INSTALLER);
        std::fs::write(&path, file)?;
        Command::new(path).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/relaunch=1"]).spawn()
    };
    run().map(drop).map_err(|e: io::Error| format!("The installer could not start: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("0.10.0", "0.9.9") && newer("1.0.0", "0.9.9") && newer("0.5.1", "0.5.0"));
        assert!(!newer("0.5.0", "0.5.0") && !newer("0.4.9", "0.5.0") && !newer("junk", "0.0.1") && !newer("1.2", "0.0.1"));
    }

    #[test]
    fn only_our_own_installer_counts() {
        let json = |name: &str, url: &str, sum: &str| {
            format!(r#"{{"tag_name":"v9.8.7","assets":[{{"name":"x"}},{{"name":"{name}","browser_download_url":"{url}","digest":"sha256:{sum}"}}]}}"#)
        };
        let good = format!("https://github.com/{PROJECT}/releases/download/v9.8.7/{INSTALLER}");
        let sum = "Ab".repeat(32);
        assert_eq!(newest(&json(INSTALLER, &good, &sum)), Some(Release { version: "9.8.7".into(), url: good.clone(), sha256: "ab".repeat(32) }));
        assert_eq!(newest(&json("other.exe", &good, &sum)), None);
        assert_eq!(newest(&json(INSTALLER, "https://github.com/someone/else/releases/download/v1/x", &sum)), None);
        assert_eq!(newest(&json(INSTALLER, &good, "")), None);
    }

    /// Reads the real list of releases and downloads the installer without starting it.
    #[test]
    #[ignore = "needs network"]
    fn live_release() {
        let r = newest(&get("", &format!("https://api.github.com/repos/{PROJECT}/releases/latest")).unwrap().text()).unwrap();
        let file = get("", &r.url).unwrap().body;
        let sum: String = sha2::Sha256::digest(&file).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(sum, r.sha256);
        println!("{} {} bytes", r.version, file.len());
    }
}
