//! File hygiene: strips metadata from outgoing photos and makes incoming file
//! names and downloads safe.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Remove EXIF/GPS/XMP/comments from a JPEG or PNG without re-encoding.
/// The JPEG orientation flag is kept so photos are not rotated.
/// Returns `None` if the data is not a well-formed JPEG/PNG.
pub fn strip_metadata(data: &[u8]) -> Option<Vec<u8>> {
    if data.starts_with(&[0xff, 0xd8]) {
        strip_jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        strip_png(data)
    } else {
        None
    }
}

fn strip_jpeg(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    let mut i = 2;
    loop {
        if *d.get(i)? != 0xff {
            return None;
        }
        let marker = *d.get(i + 1)?;
        if marker == 0xff {
            i += 1; // fill byte
            continue;
        }
        let len = u16::from_be_bytes([*d.get(i + 2)?, *d.get(i + 3)?]) as usize;
        let segment = d.get(i..i + 2 + len)?;
        match marker {
            0xda => {
                // Scan data up to the end-of-image marker; anything appended after it is dropped.
                let body = &d[i..];
                let end = body.windows(2).rposition(|w| w == [0xff, 0xd9])? + 2;
                out.extend_from_slice(&body[..end]);
                return Some(out);
            }
            0xe1 => {
                if let Some(o) = exif_orientation(segment.get(4..)?).filter(|o| (2..=8).contains(o)) {
                    out.extend_from_slice(&[0xff, 0xe1, 0, 34]);
                    out.extend_from_slice(b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
                    out.extend_from_slice(&[o as u8, 0, 0, 0, 0, 0, 0]);
                }
            }
            // Keep JFIF, ICC colour profile and Adobe colour transform; drop other APPn and comments.
            0xe0 | 0xee => out.extend_from_slice(segment),
            0xe2 if segment[4..].starts_with(b"ICC_PROFILE\0") => out.extend_from_slice(segment),
            0xe2..=0xef | 0xfe => {}
            _ => out.extend_from_slice(segment),
        }
        i += 2 + len;
    }
}

fn exif_orientation(app1: &[u8]) -> Option<u16> {
    let t = app1.strip_prefix(b"Exif\0\0")?;
    let big = t.starts_with(b"MM");
    let u16_at = |i: usize| {
        let b = [*t.get(i)?, *t.get(i + 1)?];
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |i: usize| {
        let (a, b) = (u16_at(i)? as usize, u16_at(i + 2)? as usize);
        Some(if big { a << 16 | b } else { b << 16 | a })
    };
    let ifd = u32_at(4)?;
    (0..u16_at(ifd)? as usize).map(|n| ifd + 2 + n * 12).find(|&e| u16_at(e) == Some(0x0112)).and_then(|e| u16_at(e + 8))
}

fn strip_png(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = d[..8].to_vec();
    let mut i = 8;
    loop {
        let len = u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?) as usize;
        let chunk = d.get(i..i.checked_add(len)?.checked_add(12)?)?;
        let kind = &chunk[4..8];
        if !matches!(kind, b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        i += len + 12;
    }
}

/// Turn a sender-controlled file name into one that cannot escape the folder,
/// hit a reserved device, or disguise its extension.
pub fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        // Control characters and bidi overrides ("exe.jpg" tricks).
        .filter(|c| !c.is_control() && !matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let mut clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    if clean.chars().count() > 120 {
        // Shorten the stem but keep the real extension visible.
        let ext = clean.rsplit_once('.').map(|(_, e)| e.chars().take(16).collect::<String>());
        clean = clean.chars().take(100).collect();
        if let Some(ext) = ext {
            clean = format!("{clean}.{ext}");
        }
    }
    let stem = clean.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|r| r.chars().count() == 1 && r != "0");
    if clean.is_empty() || matches!(&stem[..], "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
        clean.insert(0, '_');
    }
    clean
}

/// First free path in `dir` for `name`: `a.txt`, `a (1).txt`, ...
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let name = safe_name(name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    (0..).map(|n| if n == 0 { dir.join(&name) } else { dir.join(format!("{stem} ({n}){ext}")) }).find(|p| !p.exists()).unwrap()
}

/// Tag a download with the "Mark of the Web" so SmartScreen, Office Protected
/// View and Defender treat it as coming from the internet.
pub fn mark_of_the_web(path: &Path) -> io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0xff, marker];
        v.extend(((body.len() + 2) as u16).to_be_bytes());
        v.extend(body);
        v
    }

    fn jpeg(orientation: u8) -> Vec<u8> {
        let mut exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([orientation, 0, 0, 0]);
        exif.extend(b"GPS-SECRET");
        let mut v = vec![0xff, 0xd8];
        v.extend(seg(0xe0, b"JFIF\0"));
        v.extend(seg(0xe1, &exif));
        v.extend(seg(0xfe, b"COMMENT-SECRET"));
        v.extend(seg(0xe2, b"ICC_PROFILE\0abc"));
        v.extend(seg(0xe2, b"MPF\0SECRET"));
        v.extend(seg(0xdb, &[1; 10]));
        v.extend(seg(0xda, &[2; 6]));
        v.extend([9, 9, 0xff, 0x00, 9, 0xff, 0xd9]);
        v.extend(b"TRAILER-SECRET");
        v
    }

    #[test]
    fn jpeg_metadata_is_removed_and_orientation_kept() {
        let out = strip_metadata(&jpeg(6)).unwrap();
        assert!(!out.windows(6).any(|w| w == b"SECRET"));
        assert!(out.windows(11).any(|w| w == b"ICC_PROFILE"));
        assert!(out.ends_with(&[0xff, 0xd9]));
        // Our own output must parse back to the same orientation.
        let app1 = out.windows(6).position(|w| w == b"Exif\0\0").unwrap();
        assert_eq!(exif_orientation(&out[app1..]), Some(6));
        assert_eq!(strip_metadata(&out).unwrap(), out);
        assert!(!strip_metadata(&jpeg(1)).unwrap().windows(4).any(|w| w == b"Exif"));
    }

    #[test]
    fn png_text_is_removed() {
        let chunk = |k: &[u8], b: &[u8]| [&(b.len() as u32).to_be_bytes()[..], k, b, &[0; 4]].concat();
        let sig = b"\x89PNG\r\n\x1a\n".to_vec();
        let png = [sig.clone(), chunk(b"IHDR", &[0; 13]), chunk(b"tEXt", b"SECRET"), chunk(b"eXIf", b"SECRET"), chunk(b"IEND", b"")].concat();
        let want = [sig, chunk(b"IHDR", &[0; 13]), chunk(b"IEND", b"")].concat();
        assert_eq!(strip_metadata(&png).unwrap(), want);
    }

    #[test]
    fn malformed_images_do_not_panic() {
        let full = jpeg(6);
        for n in 0..full.len() {
            let _ = strip_metadata(&full[..n]);
        }
        assert_eq!(strip_metadata(b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIDAT"), None);
        assert_eq!(strip_metadata(b"GIF89a"), None);
    }

    #[test]
    fn hostile_names_are_neutralised() {
        assert_eq!(safe_name("../../evil.exe"), ".._.._evil.exe");
        assert_eq!(safe_name("a\\b:c.txt"), "a_b_c.txt");
        assert_eq!(safe_name("photo\u{202e}gpj.exe"), "photogpj.exe");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("comet.txt"), "comet.txt");
        assert_eq!(safe_name(" .. "), "_");
        assert_eq!(safe_name("x.exe. ."), "x.exe");
        assert!(safe_name(&("a".repeat(300) + ".exe")).ends_with(".exe"));
    }

    #[test]
    fn downloads_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("tgr-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = free_path(&dir, "a.txt");
        fs::write(&first, "x").unwrap();
        assert_eq!(free_path(&dir, "a.txt"), dir.join("a (1).txt"));
        mark_of_the_web(&first).unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "x");
        fs::remove_dir_all(dir).unwrap();
    }
}
